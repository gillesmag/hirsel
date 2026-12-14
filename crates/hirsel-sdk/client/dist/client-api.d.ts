import type { Clock, Socket } from './browser.js';
import { type CallOptions, type Subscription, type SubscriptionCodec } from './image.js';
import type { HttpOptions } from './delivery.js';
import type { DecodePayload } from './event.js';
import type { Storage } from './persistence.js';
import type { Artifact } from './kept.js';
import type { LiveRoom, RoomCodec, RoomHandlers, RoomPacing } from './room.js';
import type { Codec } from './protocol/codec.js';
import type { Frame, StorePosition, Want } from './protocol/frame.js';
import type { Outcome } from './outcome.js';
import type { Open } from './protocol/step.js';
import type { Phase } from './state.js';
import type { FeedOptions, FeedSpec } from './local-feed.js';
import type { PendingCall, Publications, Publication } from './publication.js';
export interface Transport extends Publications {
    call<R>(want: Want, args: Uint8Array, decode: (bytes: Uint8Array) => R, options?: CallOptions): PendingCall<Outcome<R>>;
    subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array, decode?: SubscriptionCodec<V, Slots, Keys>, feed?: FeedSpec): Subscription<V, Slots, Keys>;
    room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array, handlers: RoomHandlers<S, M>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys>;
}
export interface EventTransport extends Transport {
    subscribeEvent<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, topic: Uint8Array, payload: DecodePayload<P>, codec?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
}
export type State = 'Connecting' | 'Ready' | 'Backoff' | 'ConnectDenied' | 'BindingRevoked' | 'Incompatible' | 'Unbound' | 'CredentialNeeded' | 'Fenced' | 'StorageUnavailable' | 'SubjectTooLong' | 'Behind' | 'BookmarkReset' | 'Closed';
export interface Identity {
    digest: Uint8Array;
    target: string;
    n_place: bigint;
}
export interface Stub {
    readonly key: string;
    readonly args: {
        decode(bytes: Uint8Array): unknown;
    };
}
export type EntryKind = 'compute' | 'transact' | 'query' | 'granted' | 'room' | 'event';
declare const clientFields: {
    readonly 'client.call.deadline_ms': readonly [30000, 4294967295];
    readonly 'host.sdk.room_check_ms': readonly [16, 2147483647];
    readonly 'host.sdk.pending_byte_threshold': readonly [65536, number];
    readonly 'client.queue.intents_max': readonly [1024, 4294967295];
    readonly 'client.queue.bytes_max': readonly [8388608, number];
    readonly 'client.queue.age_ms': readonly [604800000, number];
    readonly 'client.images.bytes_max': readonly [67108864, number];
};
export type ClientSettings = Partial<Record<keyof typeof clientFields, number>>;
export interface BoundSettings extends RoomPacing {
    readonly deadlineMs: number;
    readonly queueIntents: number;
    readonly queueBytes: number;
    readonly queueAgeMs: number;
    readonly imagesBytes: number;
}
export declare function resolveSettings(settings?: ClientSettings): BoundSettings;
export interface Options {
    settings?: ClientSettings;
    open?: Open;
    crashDurable?: boolean;
    url: string;
    storage: Storage;
    frame?: Codec<Frame>;
    wants: Want[];
    kinds: readonly EntryKind[];
    identity?: Identity;
    stubs?: readonly Stub[];
    credential?: () => Promise<Uint8Array | undefined>;
    http?: HttpOptions;
    socket?: (url: string, protocols: string[]) => Socket;
    clock?: Clock;
    onPublication?: (unit: Publication) => void;
    onQueueCapacity?: (stream: string, position: bigint, requestBytes: bigint, replyBytes: bigint) => void;
    onRelease?: (booted: string, serving: string) => void;
    returnedError?: (want: Want, bytes: Uint8Array) => boolean;
    feeds?: FeedOptions;
    offline?: {
        readonly release: readonly Artifact[];
    };
}
export declare class ClientError extends Error {
    readonly code: string;
    constructor(code: string);
}
export declare class SubjectTooLong extends ClientError {
    readonly limit: bigint;
    readonly actual: bigint;
    constructor(limit: bigint, actual: bigint);
}
export declare class Behind extends ClientError {
    readonly applied: StorePosition;
    constructor(applied: StorePosition);
}
export declare class StorageVersion extends ClientError {
    readonly found: number;
    readonly current: number;
    constructor(found: number, current: number);
}
export declare class WindowRefused extends ClientError {
    readonly head: number;
    readonly max: number;
    constructor(head: number, max: number);
}
export declare function connectionError(phase: Phase, code: string): ClientError;
export {};
