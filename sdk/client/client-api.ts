import type {Clock, Socket} from './browser.js';
import {equal, type Change, type CallOptions, type Subscription, type SubscriptionCodec} from './image.js';
import type {HttpOptions, HttpReply} from './delivery.js';
import type {DecodeEventGroup, EventHandlers} from './event.js';
import type {Storage} from './persistence.js';
import type {LiveRoom, RoomCodec, RoomHandlers, RoomSettings} from './room.js';
import type {Codec, Outcome, SlotRow, SubscriptionEnd, Want} from './wire.js';

export interface Transport {
  call<R>(want: Want, args: Uint8Array, decode: (bytes: Uint8Array) => R, options?: CallOptions): Promise<Outcome<R>>;
  subscribe(want: Want, args: Uint8Array, onChange: (sub: Subscription, change: Change<Uint8Array, Record<number, SlotRow>>) => void,
    onEnd?: (reason: SubscriptionEnd) => void): Subscription;
  subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    onChange: (sub: Subscription<V, Slots, Keys>, change: Change<V, Slots>) => void,
    onEnd: ((reason: SubscriptionEnd) => void) | undefined,
    decode: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
  room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    handlers: RoomHandlers<S, M, V, Slots, Keys>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys>;
}

export interface EventTransport extends Transport {
  subscribeEvent<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, topic: Uint8Array,
    handlers: EventHandlers<P, V, Slots, Keys>, envelope: DecodeEventGroup<P>,
    codec?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
}

export type State = 'Connecting' | 'Ready' | 'Backoff' | 'ConnectDenied' | 'Incompatible' | 'Unbound' | 'CredentialNeeded' | 'Fenced' | 'StorageUnavailable' | 'Closed';
export interface Identity {digest: Uint8Array; target: string; n_place: bigint}
// The generated bindings' `kind`, one per `want`. Only a transact call is stored, so only its
// reply moves the stream position; a granted call's body is never re-sent once it may have run.
export type EntryKind = 'compute' | 'transact' | 'query' | 'granted' | 'room' | 'event';
/** Milliseconds on the client clock. A call can end while still waiting for a lane. */
export interface CallTiming { readonly enqueuedAt: number; readonly admittedAt?: number; readonly outcomeAt: number }
export interface Options {
  settings?: RoomSettings;
  url: string; storage: Storage; frame: Codec; wants: Want[]; kinds: readonly EntryKind[]; identity?: Identity;
  // Called for the first Hello and once per credential recovery, outside the client's
  // serialized work and storage lock. Undefined bytes mean none can be had.
  credential?: () => Promise<Uint8Array | undefined>;
  http?: HttpOptions;
  onHttpRecovered?: (reply: HttpReply) => void;
  socket?: (url: string, protocol: string) => Socket; clock?: Clock; deadlineMs?: number;
  onState?: (state: State) => void;
  onDiagnostic?: (diagnostic: string) => void;
  onRecovered?: (outcome: Outcome<Uint8Array>) => void;
  onBatch?: (version: bigint) => void;
  onCallTiming?: (timing: CallTiming) => void;
}

export class ClientError extends Error {
  constructor(public readonly code: string) { super(code); this.name = 'ClientError'; }
}
export class WindowRefused extends ClientError {
  constructor(public readonly head: number, public readonly max: number) { super('WindowRefused'); }
}

export function compareIdentity(options: Options, actual: Identity): void {
  const expected = options.identity;
  if (actual.digest.length === 0) options.onDiagnostic?.('identity unknown');
  else if (expected && expected.n_place !== actual.n_place)
    options.onDiagnostic?.(`launch identity mismatch: these bindings were generated with n_place ${expected.n_place} and the place serves ${actual.n_place}; regenerate with hirsel sdk ts --set place.n_place=${actual.n_place}`);
  else if (expected && (!equal(expected.digest, actual.digest) || expected.target !== actual.target))
    options.onDiagnostic?.('launch identity mismatch');
}
