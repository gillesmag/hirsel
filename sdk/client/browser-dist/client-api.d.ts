import type { Clock, Socket } from './browser.js';
import { type CallOptions, type Subscription, type SubscriptionCodec } from './image.js';
import type { HttpOptions, HttpReply } from './delivery.js';
import type { DecodePayload } from './event.js';
import type { Storage } from './persistence.js';
import type { LiveRoom, RoomCodec, RoomHandlers, RoomPacing } from './room.js';
import type { Codec } from './protocol/codec.js';
import type { Frame, Want } from './protocol/frame.js';
import type { Outcome } from './outcome.js';
import type { Open } from './protocol/step.js';
import type { Phase } from './state.js';
import type { PendingCall, Publications, Publication } from './publication.js';
export interface Transport extends Publications {
    call<R>(want: Want, args: Uint8Array, decode: (bytes: Uint8Array) => R, options?: CallOptions): PendingCall<Outcome<R>>;
    subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array, decode?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
    room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array, handlers: RoomHandlers<S, M>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys>;
}
export interface EventTransport extends Transport {
    subscribeEvent<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, topic: Uint8Array, payload: DecodePayload<P>, codec?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
}
export type State = 'Connecting' | 'Ready' | 'Backoff' | 'ConnectDenied' | 'Incompatible' | 'Unbound' | 'CredentialNeeded' | 'Fenced' | 'StorageUnavailable' | 'SubjectTooLong' | 'Closed';
export interface Identity {
    digest: Uint8Array;
    target: string;
    n_place: bigint;
}
export type EntryKind = 'compute' | 'transact' | 'query' | 'granted' | 'room' | 'event';
/** Milliseconds on the client clock. A call can end while still waiting for a lane. */
export interface CallTiming {
    readonly enqueuedAt: number;
    readonly admittedAt?: number;
    readonly outcomeAt: number;
}
declare const clientFields: {
    readonly 'client.call.deadline_ms': readonly [30000, 4294967295];
    readonly 'host.sdk.room_check_ms': readonly [16, 2147483647];
    readonly 'host.sdk.pending_byte_threshold': readonly [65536, number];
};
export type ClientSettings = Partial<Record<keyof typeof clientFields, number>>;
export interface BoundSettings extends RoomPacing {
    readonly deadlineMs: number;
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
    credential?: () => Promise<Uint8Array | undefined>;
    http?: HttpOptions;
    onHttpRecovered?: (reply: HttpReply) => void;
    socket?: (url: string, protocol: string) => Socket;
    clock?: Clock;
    onState?: (state: State, lastCloseCode?: number) => void;
    onDiagnostic?: (diagnostic: string) => void;
    onRecovered?: (outcome: Outcome<Uint8Array>) => void;
    onPublication?: (unit: Publication) => void;
    onCallTiming?: (timing: CallTiming) => void;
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
export declare class WindowRefused extends ClientError {
    readonly head: number;
    readonly max: number;
    constructor(head: number, max: number);
}
export declare function connectionError(phase: Phase, code: string): ClientError;
export declare function compareIdentity(options: Options, actual: Identity): void;
export {};
