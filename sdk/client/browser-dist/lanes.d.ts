import type { HttpReply } from './delivery.js';
import type { Clock } from './browser.js';
import { type EntryKind, type Options } from './client-api.js';
import type { FindWant } from './bindings.js';
import { type HttpRequest, type Installation, type Lease, type Pending, type Storage, type StreamId, type StreamRecord } from './persistence.js';
import { type SendWindow } from './credit.js';
import type { CallItem, Done, Frame, LocalDone, LocalItem, Want, WindowWant } from './protocol/frame.js';
import type { Outcome } from './outcome.js';
import type { PendingCall } from './publication.js';
import type { RecoveryIdentity, Scope } from './protocol/step.js';
import type { Phase } from './state.js';
export interface Waiter {
    resolve: (outcome: Outcome<Uint8Array>) => void;
    reject: (error: unknown) => void;
    intent: bigint;
    order: bigint;
    deadlineAt?: number;
    validate?: (bytes: Uint8Array) => unknown;
}
export interface Binding {
    readonly slot: number;
    readonly kind: EntryKind;
}
export type Leased = readonly [stream: string, lease: Lease, binding?: Binding];
export interface QueuedCall extends Waiter {
    want: Want;
    args: Uint8Array;
    binding?: Binding;
    http?: HttpRequest;
    queue?: string;
    failed?: (bytes: Uint8Array) => boolean;
}
export interface Lane {
    readonly id: number;
    stream: string;
    record: StreamRecord;
    lease: Lease;
    call?: Waiter;
    binding?: Binding;
    abort?: AbortController;
    retry?: unknown;
    remintOnWelcome?: boolean;
    connectDenied?: boolean;
}
export interface Completion {
    lane: Lane;
    outcome: Outcome<Uint8Array>;
    advance: boolean;
    retire?: boolean;
    http?: HttpReply;
    deliveryVersion?: bigint;
}
export declare function rejectLaneCall(lane: Lane, error: Error): void;
export declare function indexBindings(findWant: FindWant, kinds: readonly EntryKind[]): (want: Want) => Binding | undefined;
export type FindBinding = ReturnType<typeof indexBindings>;
export declare function readInstallation(storage: Storage): Promise<{
    state: Installation;
    reset: boolean;
}>;
export declare function loadLanes(options: Options, bindingFor: FindBinding, leased: Array<[string, Lease]>, state: Installation, reset: boolean): Promise<{
    lanes: Leased[];
    lost: (bigint | undefined)[];
}>;
export declare function recoverLanes(state: Installation, leased: readonly Leased[], bindingFor: FindBinding, onLost: (intent: bigint) => void): {
    changed: boolean;
    lanes: Leased[];
};
export declare const unrecovered: (w: Want) => boolean;
export declare const callSize: (call: QueuedCall) => number;
export declare function callDemand(lanes: Iterable<Lane>, local: Iterable<QueuedCall>, queue: Iterable<QueuedCall>): WindowWant;
export declare function takeCalls(calls: Iterable<QueuedCall>, window: SendWindow, count: number, bytes: number): {
    stored: QueuedCall[];
    local: QueuedCall[];
};
export declare function takeRecovery(lanes: Iterable<Lane>, window: SendWindow, phase: Extract<Phase, {
    tag: 'Ready';
}>): {
    ready: Lane[];
    count: number;
    bytes: number;
};
export declare function needsRemint({ id, sent, minter }: StreamRecord, installation: bigint, now: bigint, age: bigint): boolean;
export declare function buildCallFrame(window: SendWindow, calls: CallItem[], local: LocalItem[]): Frame | undefined;
export declare const deadlineRefused: Outcome<Uint8Array>;
export declare const expired: (call: Waiter | undefined, now: number) => boolean;
export declare function armDeadline(clock: Clock, deadline: number, expire: () => void): () => void;
export declare function queueWaiter(clock: Clock, args: Omit<QueuedCall, 'resolve' | 'reject'>, signal: AbortSignal | undefined, deadlineMs: number | undefined, drop: (call: Waiter, why: {
    error?: unknown;
}) => void): [QueuedCall, PendingCall<Outcome<Uint8Array>>];
export declare class HttpWaiters {
    private readonly pending;
    add(lane: Lane, record?: StreamRecord): void;
    remove(lane: Lane): void;
    replace(lane: Lane, record: StreamRecord): void;
    find(want: Want, request: HttpRequest): Lane | undefined;
}
export declare function owedRecoveries(lanes: Iterable<Lane>, scope: Scope | undefined): RecoveryIdentity[];
export declare function owner(lanes: ReadonlyMap<string, Lane>, row: Done): Lane | undefined;
export declare const pendingFor: (record: StreamRecord, call: QueuedCall, installation: bigint) => Pending;
export declare function settledRecord({ lane, advance, retire }: Completion): StreamRecord;
export declare function inspectOutcomes(lanes: ReadonlyMap<string, Lane>, local: ReadonlyMap<bigint, QueuedCall>, done: readonly Done[], replies: readonly LocalDone[]): ReadonlyMap<bigint, number> | undefined;
export declare function storedAnswers(lanes: ReadonlyMap<string, Lane>, rows: readonly Done[], deliveryVersion: bigint, seen?: Set<Lane>): Completion[];
export declare class KeyedTime {
    private readonly clock;
    at: bigint;
    retention: bigint;
    private atClock;
    constructor(clock: Clock);
    sample(at: bigint, retention?: bigint): void;
    now(): bigint;
}
export declare function mintStream(t: bigint): StreamId;
