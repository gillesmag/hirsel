import type { Clock } from './browser.js';
import type { KernelEvent, Transition } from './kernel.js';
import { type Binding, type Lane, type QueuedCall, type Waiter } from './lanes.js';
import type { Outcome } from './outcome.js';
import { type Caller, type Installation, type InstallationScope, type Lease, type QueueEdits, type RetainedOutcome, type Storage, type Stored, type StreamEdits } from './persistence.js';
import type { Want } from './protocol/frame.js';
import type { PendingIntent } from './protocol/step.js';
import type { Fate } from './publication.js';
export interface Item {
    record: Stored;
    readonly key: string;
    readonly queue: Queue;
    readonly call: QueuedCall;
    durable: boolean;
    withdrawn?: true;
    lane?: Lane;
    local?: bigint;
}
export interface Queue {
    readonly token: bigint;
    lease?: Lease;
    readonly items: Item[];
    lane?: Lane;
}
export interface Settlement {
    readonly edits: QueueEdits;
    applied(): void;
}
export interface Adopted {
    readonly edits: QueueEdits;
    readonly restore: PendingIntent[];
    readonly fates: Fate[];
}
interface Host {
    readonly storage: Storage;
    readonly scope: InstallationScope;
    readonly clock: Clock;
    readonly ageMs: number;
    caller(): Caller | null;
    bindingFor(want: Want): Binding | undefined;
    returnedError?: (want: Want, bytes: Uint8Array) => boolean;
    locked<T>(fn: () => Promise<T>): Promise<T>;
    patch(streams: StreamEdits, queue: QueueEdits): Promise<boolean>;
    reduce(event: KernelEvent): Transition;
    record(delivery: {
        fate: Fate;
        call?: Waiter;
    }): void;
    withdrawn(): void;
    enqueue(fn: () => Promise<void>): Promise<void>;
    expired(item: Item): Promise<void>;
    pump(): void;
    leaseLost(): Promise<void>;
}
export declare class Queues {
    private readonly host;
    private readonly own;
    private readonly held;
    private readonly byKey;
    private readonly byIntent;
    private timer?;
    private stopped;
    constructor(host: Host);
    token(key: string): bigint;
    submit(call: QueuedCall, key: string, order: bigint, deadlineMs: number | undefined, signal: AbortSignal | undefined): Promise<void>;
    private lease;
    private watch;
    adopt(state: Installation, leased: ReadonlySet<string>): Promise<Adopted>;
    private pendingIntent;
    attach(lane: Lane): boolean;
    heads(): QueuedCall[];
    item(call: QueuedCall | Waiter | undefined): Item | undefined;
    laneOf(call: QueuedCall): Lane | undefined;
    reserved(): Set<Lane>;
    bound(call: QueuedCall, lane: Lane): void;
    dropped(lane: Lane): void;
    private expiry;
    private waiting;
    sweep(): Promise<void>;
    private arm;
    private detach;
    detachAll(error: unknown): void;
    unwait(item: Item): void;
    deadlineAt(call: Waiter | undefined): number | undefined;
    private withdraw;
    private forget;
    settle(key: string | undefined, outcome: Outcome<Uint8Array> | RetainedOutcome, deliveryVersion?: bigint): Settlement;
    private returnedError;
    finish(ended: ReadonlyArray<readonly [Item, Outcome<Uint8Array> | RetainedOutcome, bigint?]>): Promise<void>;
    refuse(call: QueuedCall, why: string | Outcome<Uint8Array> | RetainedOutcome, deliveryVersion?: bigint): Promise<void>;
    sending(calls: readonly QueuedCall[]): Promise<boolean>;
    lost(call: QueuedCall): void;
    bind(caller: Caller): Settlement;
    move(caller: Caller): Settlement;
    release(error: unknown): Promise<void>;
    close(): Promise<void>;
    acknowledge(intent: bigint): Promise<void>;
}
export {};
