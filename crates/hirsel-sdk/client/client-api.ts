import type {Clock, Socket} from './browser.js';
import {type CallOptions, type Subscription, type SubscriptionCodec} from './image.js';
import type {HttpOptions} from './delivery.js';
import type {DecodePayload} from './event.js';
import type {Storage} from './persistence.js';
import type {Artifact} from './kept.js';
import type {LiveRoom, RoomCodec, RoomHandlers, RoomPacing} from './room.js';
import type {Codec} from './protocol/codec.js';
import type {Frame, StorePosition, Want} from './protocol/frame.js';
import type {Outcome} from './outcome.js';
import type {Open} from './protocol/step.js';
import type {Phase} from './state.js';
import type {FeedOptions, FeedSpec} from './local-feed.js';
import type {PendingCall, Publications, Publication} from './publication.js';

export interface Transport extends Publications {
  call<R>(want: Want, args: Uint8Array, decode: (bytes: Uint8Array) => R, options?: CallOptions): PendingCall<Outcome<R>>;
  subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    decode?: SubscriptionCodec<V, Slots, Keys>, feed?: FeedSpec): Subscription<V, Slots, Keys>;
  room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array,
    handlers: RoomHandlers<S, M>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys>;
}

export interface EventTransport extends Transport {
  subscribeEvent<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, topic: Uint8Array,
    payload: DecodePayload<P>, codec?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
}

export type State = 'Connecting' | 'Ready' | 'Backoff' | 'ConnectDenied' | 'BindingRevoked' | 'Incompatible' | 'Unbound' | 'CredentialNeeded' | 'Fenced' | 'StorageUnavailable' | 'SubjectTooLong' | 'Behind' | 'BookmarkReset' | 'Closed';
export interface Identity {digest: Uint8Array; target: string; n_place: bigint}
// The generated bindings' `kind`, one per `want`. Only a transact call is stored, so only its
// reply moves the stream position; a granted call's body is never re-sent once it may have run.
export interface Stub { readonly key: string; readonly args: {decode(bytes: Uint8Array): unknown} }
export type EntryKind = 'compute' | 'transact' | 'query' | 'granted' | 'room' | 'event';
// Each tuple gives the default and the largest exact value accepted by the host API.
const clientFields = {
  // Milliseconds sent in the u32 wire deadline and the default time a compute, granted, query, room or event call can wait when submitted before Ready. A transact call is stored, takes no default deadline and is bounded by `client.queue.age_ms`. A local timeout after possible execution reports LocallyUnknown.
  'client.call.deadline_ms': [30000, 4294967295],
  // Milliseconds between checks while an unsent Set waits for the socket.
  'host.sdk.room_check_ms': [16, 2147483647],
  // Unsent socket bytes. Set waits at equality and Send drops above the threshold.
  'host.sdk.pending_byte_threshold': [65536, Number.MAX_SAFE_INTEGER],
  // Stored transact intents one Caller can hold in one installation, counting waiting, sent and retained intents. A transact call past it is refused with CallQueueFull and stores nothing.
  'client.queue.intents_max': [1024, 4294967295],
  // Argument bytes of the stored transact intents one Caller can hold in one installation. A transact call past it is refused with CallQueueFull and stores nothing.
  'client.queue.bytes_max': [8388608, Number.MAX_SAFE_INTEGER],
  // Milliseconds a stored transact intent can wait before the client sends it. The default is 7 days. An intent that reaches it unsent ends with the local refusal QueueAge.
  'client.queue.age_ms': [604800000, Number.MAX_SAFE_INTEGER],
  // Bytes of query image snapshots one installation stores. A write past it evicts the snapshot of the least recently published handle first, and an image larger than it is not stored.
  'client.images.bytes_max': [67108864, Number.MAX_SAFE_INTEGER],
} as const;
export type ClientSettings = Partial<Record<keyof typeof clientFields, number>>;
export interface BoundSettings extends RoomPacing {
  readonly deadlineMs: number; readonly queueIntents: number; readonly queueBytes: number; readonly queueAgeMs: number;
  readonly imagesBytes: number;
}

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
  return {deadlineMs: resolve('client.call.deadline_ms'), checkMs: resolve('host.sdk.room_check_ms'), threshold: resolve('host.sdk.pending_byte_threshold'),
    queueIntents: resolve('client.queue.intents_max'), queueBytes: resolve('client.queue.bytes_max'), queueAgeMs: resolve('client.queue.age_ms'),
    imagesBytes: resolve('client.images.bytes_max')};
}

export interface Options {
  settings?: ClientSettings;
  open?: Open;
  crashDurable?: boolean;
  url: string; storage: Storage; frame?: Codec<Frame>; wants: Want[]; kinds: readonly EntryKind[]; identity?: Identity;
  // The generated bindings' `stub`, one per `want`: the entry's canonical export key and argument codec. A
  // preview registry resolves stored intents through it (sdk.md "L3 reconciliation").
  stubs?: readonly Stub[];
  // Called for the first upgrade and once per credential recovery, outside the client's
  // serialized work and storage lock. Undefined bytes mean none can be had.
  credential?: () => Promise<Uint8Array | undefined>;
  http?: HttpOptions;
  // `protocols` lists the wire revision, the neutral protocol, and any credential entry.
  socket?: (url: string, protocols: string[]) => Socket; clock?: Clock;
  // Receives every unit, including one published while `Client.open` is still running.
  onPublication?: (unit: Publication) => void;
  // The pending position keeps its binding. A new connection can offer different backing.
  onQueueCapacity?: (stream: string, position: bigint, requestBytes: bigint, replyBytes: bigint) => void;
  // Hex SHA-256 digests of the booted document and the release serving this connection.
  onRelease?: (booted: string, serving: string) => void;
  // Whether the returned bytes of a stored intent are the entry's declared error. A restored
  // intent has no caller to decode its reply, so this decides whether it is deleted or retained.
  returnedError?: (want: Want, bytes: Uint8Array) => boolean;
  // How `Client.feeds` reads stored intents and names its bases.
  feeds?: FeedOptions;
  // The verified code this host boots offline: a pin names it and a cold reopen requires it. Without it
  // a pin answers Unsupported(offline-release) and no kept image reopens.
  offline?: {readonly release: readonly Artifact[]};
}

export class ClientError extends Error {
  constructor(public readonly code: string) { super(code); this.name = 'ClientError'; }
}
export class SubjectTooLong extends ClientError {
  constructor(public readonly limit: bigint, public readonly actual: bigint) { super('SubjectTooLong'); }
}
export class Behind extends ClientError {
  constructor(public readonly applied: StorePosition) { super('Behind'); }
}
// Browser storage of another client version that the client could not replace: a later version, or
// an earlier one that another tab still holds open.
export class StorageVersion extends ClientError {
  constructor(public readonly found: number, public readonly current: number) { super('StorageVersion'); }
}
export class WindowRefused extends ClientError {
  constructor(public readonly head: number, public readonly max: number) { super('WindowRefused'); }
}

export function connectionError(phase: Phase, code: string): ClientError {
  if (phase.tag === 'SubjectTooLong') return new SubjectTooLong(phase.limit, phase.actual);
  if (phase.tag === 'Behind') return new Behind(phase.applied);
  return new ClientError(code);
}
