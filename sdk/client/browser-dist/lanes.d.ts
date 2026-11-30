import type { HttpReply } from './delivery.js';
import type { Clock } from './browser.js';
import { type EntryKind, type Options } from './client-api.js';
export { copyWant, sameWant } from './bindings.js';
import { type HttpRequest, type Installation, type Lease, type Pending, type StreamRecord } from './persistence.js';
import { type SendWindow } from './credit.js';
import type { CallItem, Done, Frame, LocalDone, LocalItem, Want, WindowWant } from './protocol/frame.js';
import type { Outcome } from './outcome.js';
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
    timing?: ReturnType<typeof timeCall>;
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
export declare function resolveBinding(wants: readonly Want[], kinds: readonly EntryKind[], want: Want): Binding | undefined;
export declare function loadLanes(options: Options, wants: Want[], kinds: readonly EntryKind[], leased: Array<[string, Lease]>): Promise<{
    state: Installation;
    lanes: Leased[];
}>;
export declare function timeCall(clock: Clock, observe: NonNullable<Options['onCallTiming']>): {
    admit(): void;
    settle(): void;
};
export declare const unrecovered: (w: Want) => boolean;
export declare const callSize: (call: QueuedCall) => number;
export declare function callDemand(lanes: Iterable<Lane>, local: Iterable<QueuedCall>, queue: Iterable<QueuedCall>): WindowWant;
export declare function takeCalls(calls: Iterable<QueuedCall>, window: SendWindow): {
    stored: QueuedCall[];
    local: QueuedCall[];
};
export declare function buildCallFrame(window: SendWindow, calls: CallItem[], local: LocalItem[]): Frame | undefined;
export declare const deadlineRefused: Outcome<Uint8Array>;
export declare const expired: (call: Waiter | undefined, now: number) => boolean;
export declare function armDeadline(clock: Clock, deadline: number, expire: () => void): () => void;
export declare function waitingHttp(lanes: Iterable<Lane>, want: Want, request: HttpRequest): Lane | undefined;
export declare const owner: (lanes: Iterable<Lane>, row: Done) => Lane | undefined;
export declare const pendingFor: (record: StreamRecord, call: QueuedCall, installation: bigint) => Pending;
export declare function settle(state: Installation, { lane, advance, retire }: Completion): void;
export declare function inspectOutcomes(lanes: Iterable<Lane>, local: ReadonlyMap<bigint, QueuedCall>, done: readonly Done[], replies: readonly LocalDone[]): ReadonlyMap<bigint, number> | undefined;
export declare function storedAnswers(lanes: Iterable<Lane>, rows: readonly Done[], deliveryVersion: bigint, seen?: Set<Lane>): Completion[];
