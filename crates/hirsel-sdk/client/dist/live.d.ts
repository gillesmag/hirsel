import { type EventTransport, type Options } from './client-api.js';
export { Behind, ClientError, StorageVersion, SubjectTooLong, WindowRefused } from './client-api.js';
export type { EntryKind, EventTransport, Identity, Options, State, Transport } from './client-api.js';
import { type HttpRequest, type StreamId } from './persistence.js';
export { CorruptState, RECOVERY_VERSION, intact, validCaller, validHttpRequest } from './persistence.js';
export type { Clock, Socket } from './browser.js';
export type { Caller, HttpRequest, Installation, Lease, Pending, QueueEdits, RetainedOutcome, Storage, Stored, StreamId, StreamRecord } from './persistence.js';
import { type CallOptions, type Subscription, type SubscriptionCodec } from './image.js';
import type { Item } from './queues.js';
import type { PendingCall, Publication } from './publication.js';
export type { Fate, PendingCall, Publication, Publications } from './publication.js';
import { type LiveRoom, type RoomCodec, type RoomHandlers } from './room.js';
import { subscribeHttp } from './http-subscribe.js';
import { type DecodePayload } from './event.js';
export type { DecodePayload, EventGap, Occurrence } from './event.js';
export type { LiveRoom, PeerId, RoomCodec, RoomFullReason, RoomHandlers, RoomPeer, RoomPeersChange, RoomPlayout, RoomSample, ValueCodec } from './room.js';
export { RoomPlayouts } from './room.js';
export type { Access, CallOptions, Change, Frozen, RowChange, Subscription, SubscriptionCodec, SubscriptionControl } from './image.js';
import { type Phase } from './state.js';
import { type SessionAction } from './kernel.js';
import { type FeedSpec, type LocalFeeds } from './local-feed.js';
export type { RoundTrip } from './round-trip.js';
export type { Artifact, Attestation, Basis, CodeRef, KeptHeader, KeptImages, OfflinePolicy, OpenResult, PinRequest, PinResult, Progress, QueueProof, Restored } from './kept.js';
export { lookup, type Answer, type Cover, type SlotCover, type Span } from './cover.js';
import type { Done, Frame, Want } from './protocol/frame.js';
import type { Outcome } from './outcome.js';
export type { Done, Entry, Fault, Frame, Group, Part, Refusal, Room, RoomUpdate, Row as SlotRow, Want } from './protocol/frame.js';
export type { Option, Codec } from './protocol/codec.js';
export type { Outcome, SubscriptionEnd } from './outcome.js';
import { type Completion, type Waiter } from './lanes.js';
import { Session } from './session.js';
import { type HttpReply } from './delivery.js';
export type { HttpReply } from './delivery.js';
export declare class Client extends Session implements EventTransport {
    private readonly selection;
    private readonly scratchWant;
    readonly feeds: LocalFeeds;
    static open(options: Options): Promise<Client>;
    private restore;
    /** Resolves once the stored installation, queues and retained failures are loaded. It never waits for a connection. */
    whenOpen(): Promise<void>;
    protected effects(scope: Phase, actions: readonly SessionAction[]): Promise<void>;
    private openSocket;
    protected incompatible(code: number, epoch?: number): Promise<void>;
    reconnect(): void;
    private bindWelcome;
    private switchCaller;
    /** Deletes a retained intent. Rejects with `ClientError('NotRetained')` for any other. */
    acknowledge(intent: bigint): Promise<void>;
    observe(listener: (unit: Publication) => void): () => void;
    /**
     * Asks the Place for the latest completed position of the Caller's `stream`. The answer is
     * published as a `Latest` unit. One ask is outstanding at a time: a second throws
     * `ClientError('LatestOutstanding')`.
     */
    latest(stream: StreamId): void;
    private startSession;
    call<R>(want: Want, args: Uint8Array, decode: (bytes: Uint8Array) => R, options?: CallOptions): PendingCall<Outcome<R>>;
    /** @internal Used by generated Subscribe bindings. */
    httpSubscribe(...args: Parameters<typeof subscribeHttp> extends [unknown, ...infer Rest] ? Rest : never): import("./http-subscribe.js").SseSubscription;
    /** @internal Used by generated Subscribe bindings to share session recovery. */
    httpSubscribeCredential(signal: AbortSignal): Promise<{
        authorization: string | undefined;
        signal: AbortSignal;
        refused: (cause: string, retried: boolean) => Promise<void>;
    }>;
    callHttp(want: Want, request: HttpRequest): Promise<Outcome<HttpReply>> & {
        readonly intent?: bigint;
    };
    private queueCall;
    protected drop(call: Waiter, why: {
        error?: unknown;
    }, locked?: boolean): Promise<void>;
    protected expire(item: Item): Promise<void>;
    private callDemand;
    private readonly windowCursors;
    private readonly fillWindowCursors;
    private refuseWindow;
    private pump;
    private pumpAfterSweep;
    private pumpFinish;
    private hasExpiredLane;
    private pumpLegacy;
    protected schedulePump(): void;
    private readonly enqueuePump;
    private readonly runPump;
    private dispatch;
    private addLane;
    private prepareLanes;
    private sendCallFrame;
    private startHttp;
    private edit;
    private moveStream;
    private swapLease;
    private noteLost;
    private remint;
    private httpOutcome;
    private retryPending;
    protected completeCalls(done: readonly Completion[]): Promise<void>;
    private finishRefusal;
    protected outcomes(rows: readonly Done[], deliveryVersion: bigint): Promise<void>;
    protected finishLocal(id: bigint, outcome: Outcome<Uint8Array>, deliveryVersion?: bigint): Promise<void>;
    private finish;
    private retire;
    private dropLane;
    private fence;
    subscribe(want: Want, args: Uint8Array): Subscription;
    subscribe<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array, decode: SubscriptionCodec<V, Slots, Keys>, feed?: FeedSpec): Subscription<V, Slots, Keys>;
    private restoreImage;
    subscribeEvent<P, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, topic: Uint8Array, payload: DecodePayload<P>, codec?: SubscriptionCodec<V, Slots, Keys>): Subscription<V, Slots, Keys>;
    room<S, M, V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(want: Want, args: Uint8Array, handlers: RoomHandlers<S, M>, decode: SubscriptionCodec<V, Slots, Keys>, live: RoomCodec<S, M>): LiveRoom<S, M, V, Slots, Keys>;
    protected roomFrame(frame: Frame): void;
    protected subscribeAll(): Promise<void>;
    protected send(frame: Frame, epoch: number, operation?: bigint): Promise<void>;
    close(): Promise<void>;
}
