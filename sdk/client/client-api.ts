import type {Clock, Socket} from './browser.js';
import {equal, type CallOptions, type Subscription, type SubscriptionCodec} from './image.js';
import type {HttpOptions, HttpReply} from './delivery.js';
import type {DecodePayload} from './event.js';
import type {Storage} from './persistence.js';
import type {LiveRoom, RoomCodec, RoomHandlers, RoomPacing} from './room.js';
import type {Codec} from './protocol/codec.js';
import type {Frame, Want} from './protocol/frame.js';
import type {Outcome} from './outcome.js';
import type {Open} from './protocol/step.js';
import type {Phase} from './state.js';
import type {PendingCall, Publications, Publication} from './publication.js';

export interface Transport extends Publications {
  call<R>(want: Want, args: Uint8Array, decode: (bytes: Uint8Array) => R, options?: CallOptions): PendingCall<Outcome<R>>;
  subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    decode?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
  room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    handlers: RoomHandlers<S, M>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys>;
}

export interface EventTransport extends Transport {
  subscribeEvent<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, topic: Uint8Array,
    payload: DecodePayload<P>, codec?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
}

export type State = 'Connecting' | 'Ready' | 'Backoff' | 'ConnectDenied' | 'Incompatible' | 'Unbound' | 'CredentialNeeded' | 'Fenced' | 'StorageUnavailable' | 'SubjectTooLong' | 'Closed';
export interface Identity {digest: Uint8Array; target: string; n_place: bigint}
// The generated bindings' `kind`, one per `want`. Only a transact call is stored, so only its
// reply moves the stream position; a granted call's body is never re-sent once it may have run.
export type EntryKind = 'compute' | 'transact' | 'query' | 'granted' | 'room' | 'event';
/** Milliseconds on the client clock. A call can end while still waiting for a lane. */
export interface CallTiming { readonly enqueuedAt: number; readonly admittedAt?: number; readonly outcomeAt: number }
// Each tuple gives the default and the largest exact value accepted by the host API.
const clientFields = {
  // Milliseconds sent in the u32 wire deadline. A local timeout after possible execution reports LocallyUnknown.
  'client.call.deadline_ms': [30000, 4294967295],
  // Milliseconds between checks while an unsent Set waits for the socket.
  'host.sdk.room_check_ms': [16, 2147483647],
  // Unsent socket bytes. Set waits at equality and Send drops above the threshold.
  'host.sdk.pending_byte_threshold': [65536, Number.MAX_SAFE_INTEGER],
} as const;
export type ClientSettings = Partial<Record<keyof typeof clientFields, number>>;
export interface BoundSettings extends RoomPacing { readonly deadlineMs: number }

export function resolveSettings(settings: ClientSettings = {}): BoundSettings {
  for (const key of Object.keys(settings)) {
    if (!Object.hasOwn(clientFields, key)) throw new RangeError(`SDK client settings: unknown setting ${key}`);
  }
  function resolve(key: keyof typeof clientFields): number {
    const [fallback, max] = clientFields[key];
    if (!Object.hasOwn(settings, key)) return fallback;
    const value = settings[key];
    if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1 || value > max)
      throw new RangeError(`SDK client settings: ${key} must be an integer from 1 through ${max}`);
    return value;
  }
  return {deadlineMs: resolve('client.call.deadline_ms'), checkMs: resolve('host.sdk.room_check_ms'), threshold: resolve('host.sdk.pending_byte_threshold')};
}

export interface Options {
  settings?: ClientSettings;
  open?: Open;
  crashDurable?: boolean;
  url: string; storage: Storage; frame?: Codec<Frame>; wants: Want[]; kinds: readonly EntryKind[]; identity?: Identity;
  // Called for the first Hello and once per credential recovery, outside the client's
  // serialized work and storage lock. Undefined bytes mean none can be had.
  credential?: () => Promise<Uint8Array | undefined>;
  http?: HttpOptions;
  onHttpRecovered?: (reply: HttpReply) => void;
  socket?: (url: string, protocol: string) => Socket; clock?: Clock;
  onState?: (state: State, lastCloseCode?: number) => void;
  onDiagnostic?: (diagnostic: string) => void;
  onRecovered?: (outcome: Outcome<Uint8Array>) => void;
  onPublication?: (unit: Publication) => void;
  onCallTiming?: (timing: CallTiming) => void;
}

export class ClientError extends Error {
  constructor(public readonly code: string) { super(code); this.name = 'ClientError'; }
}
export class SubjectTooLong extends ClientError {
  constructor(public readonly limit: bigint, public readonly actual: bigint) { super('SubjectTooLong'); }
}
export class WindowRefused extends ClientError {
  constructor(public readonly head: number, public readonly max: number) { super('WindowRefused'); }
}

export function connectionError(phase: Phase, code: string): ClientError {
  return phase.tag === 'SubjectTooLong'
    ? new SubjectTooLong(phase.limit, phase.actual)
    : new ClientError(code);
}

export function compareIdentity(options: Options, actual: Identity): void {
  const expected = options.identity;
  if (actual.digest.length === 0) options.onDiagnostic?.('identity unknown');
  else if (expected && expected.n_place !== actual.n_place)
    options.onDiagnostic?.(`launch identity mismatch: these bindings were generated with n_place ${expected.n_place} and the place serves ${actual.n_place}; regenerate with hirsel sdk ts --set place.n_place=${actual.n_place}`);
  else if (expected && (!equal(expected.digest, actual.digest) || expected.target !== actual.target))
    options.onDiagnostic?.('launch identity mismatch');
}
