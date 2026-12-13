import type { Caller, StreamId, Want } from './protocol/frame.js';
export type { Caller, StreamId } from './protocol/frame.js';
import type { Outcome } from './outcome.js';
export declare const formContentType = "application/x-www-form-urlencoded";
export interface HttpRequest {
    readonly path: string;
    readonly body?: string;
    readonly contentType?: typeof formContentType;
}
export interface Pending {
    p: bigint;
    readonly intent: bigint;
    readonly order: bigint;
    readonly want: Want;
    readonly args: Uint8Array;
    slot: number;
    readonly http?: HttpRequest;
    inflight: boolean;
    untouched: boolean;
    remintsLeft: 0 | 1;
    readonly queue?: string;
}
export type RetainedOutcome = Exclude<Outcome<Uint8Array>, {
    tag: 'Abandoned' | 'InDoubt';
}> | {
    tag: 'LocalRefusal';
    value: string;
};
export interface OwedDelivery {
    readonly unit: bigint;
    readonly index: number;
    readonly epoch: bigint;
    readonly stream: string;
    readonly version?: bigint;
    readonly outcome: Exclude<Outcome<Uint8Array>, {
        tag: 'Abandoned' | 'InDoubt';
    }>;
}
export interface Stored {
    readonly queue: bigint;
    readonly key: string;
    readonly order: bigint;
    readonly intent: bigint;
    readonly caller: Caller | null;
    readonly want: Want;
    readonly args: Uint8Array;
    readonly at: number;
    readonly deadlineMs?: number;
    readonly position?: bigint;
    readonly sent?: true;
    readonly delivery?: OwedDelivery;
    readonly retained?: {
        readonly outcome: RetainedOutcome;
        readonly deliveryVersion?: bigint;
    };
}
export interface QueueHeader {
    token: bigint;
    epoch: bigint;
    genesis: boolean;
    history: {
        hi: bigint;
        lo: bigint;
    };
    branch: number;
    settled?: bigint;
    allocated?: bigint;
}
export interface StreamRecord {
    ordered?: QueueHeader;
    readonly caller: Caller | null;
    next: bigint;
    pending?: Pending;
    retired: boolean;
    readonly id?: StreamId;
    minter: bigint | null;
    sent: boolean;
}
export declare const RECOVERY_VERSION = 8;
export interface Installation {
    readonly version: typeof RECOVERY_VERSION;
    readonly installation: bigint;
    readonly generation: bigint;
    caller: Caller | null;
    directory: string[];
    streams: Record<string, StreamRecord>;
    queue: Record<string, Stored>;
}
export interface Lease {
    release(): Promise<void>;
    lost: Promise<void>;
}
export type InstallationScope = Pick<Installation, 'installation' | 'generation'>;
export type StreamEdits = Readonly<Record<string, StreamRecord>>;
export type QueueEdits = Readonly<Record<string, Stored | null>>;
export interface InstallationRows {
    readonly caller: Caller | null;
    stream(name: string): Readonly<StreamRecord> | undefined;
    intent(key: string): Stored | undefined;
    nextDeliveryUnit(lastGroup: number): bigint;
}
export interface MemorySlot {
    readonly queue: bigint;
    readonly key: string;
    readonly order: bigint;
    readonly intent: bigint;
    caller: Caller | null;
    readonly want: Want;
    readonly args: Uint8Array;
    readonly at: number;
    readonly deadlineMs?: number;
    position?: bigint;
    sent?: true;
    delivery?: OwedDelivery;
    retained?: {
        readonly outcome: RetainedOutcome;
        readonly deliveryVersion?: bigint;
    };
    readonly epoch: number;
    live: boolean;
}
export interface MemoryIssueEntry {
    stream: string;
    slot: MemorySlot;
    position: bigint;
    once: boolean;
    allocate: boolean;
}
export interface MemorySettleEntry {
    slot: MemorySlot;
    delivery: OwedDelivery;
    retained?: {
        readonly outcome: RetainedOutcome;
        readonly deliveryVersion?: bigint;
    };
}
export interface MemoryLedger {
    readonly caller: Caller | null;
    readonly epoch: number;
    matchesCaller(caller: Caller | null): boolean;
    stream(name: string): Readonly<StreamRecord> | undefined;
    nextDeliveryUnit(lastGroup: number): bigint;
    slot(queue: bigint, order: bigint, cached?: MemorySlot): MemorySlot | undefined;
    admit(records: readonly Stored[], slots: (MemorySlot | undefined)[], shareRequest: boolean, count?: number): void;
    admitOne(record: Stored, shareRequest: boolean): MemorySlot;
    commitIssue(entries: readonly MemoryIssueEntry[], count?: number): void;
    commitIssueOne(stream: string, slot: MemorySlot, position: bigint, once: boolean, allocate: boolean): void;
    commitSettle(entries: readonly MemorySettleEntry[], settledStreams: readonly string[], settledPositions: readonly bigint[], shareRequest: boolean, retiring?: string, entryCount?: number, settledCount?: number): void;
    commitSettleOne(slot: MemorySlot, delivery: OwedDelivery, retained: Stored['retained'] | undefined, stream: string, settled: bigint | undefined, shareRequest: boolean): void;
    commitReceipt(slots: readonly MemorySlot[], count?: number): void;
    commitReceiptOne(slot: MemorySlot): void;
}
export declare const runMemoryInstallation: unique symbol;
export declare const tryMemoryLock: unique symbol;
export declare const unlockMemoryLock: unique symbol;
export declare const patchMemory: unique symbol;
export declare const readInstallationRows: unique symbol;
export declare const memoryLedger: unique symbol;
export interface Storage {
    [patchMemory]?(scope: InstallationScope, streams: StreamEdits, queue: QueueEdits, shareRequest: boolean): boolean | undefined;
    [runMemoryInstallation]?<T>(work: () => T | Promise<T>): {
        value: T | Promise<T>;
    } | undefined;
    [tryMemoryLock]?(): boolean;
    [unlockMemoryLock]?(): void;
    [readInstallationRows]?(scope: InstallationScope): InstallationRows | undefined | Promise<InstallationRows | undefined>;
    [memoryLedger]?(scope: InstallationScope): MemoryLedger | undefined;
    readonly version: number;
    readonly durability?: 'crash';
    lock(name: string, wait: boolean): Promise<Lease | null>;
    read(): Promise<Installation | null>;
    write(state: Installation): Promise<void>;
    patch(scope: InstallationScope, streams: StreamEdits, queue: QueueEdits): Promise<boolean>;
    image(key: string): Promise<Uint8Array | null>;
    putImage(key: string, snapshot: Uint8Array, bytesMax: number): Promise<void>;
    clearImages(): Promise<void>;
}
export interface SnapshotRow {
    readonly slot: number;
    readonly key: Uint8Array;
    readonly value: Uint8Array;
}
export interface Snapshot {
    readonly value: Uint8Array;
    readonly rows: readonly SnapshotRow[];
}
export declare function imageKey(caller: Caller, want: Want, args: Uint8Array): Promise<string>;
export declare function encodeSnapshot(key: string, { value, rows }: Snapshot): Uint8Array;
export declare function decodeSnapshot(bytes: Uint8Array, key: string): Snapshot | null;
export interface ImageIndex {
    seq: number;
    entries: Record<string, [bytes: number, seq: number]>;
}
export declare function admitImage(index: ImageIndex, key: string, bytes: number, bytesMax: number): {
    store: boolean;
    evict: string[];
};
export declare const matchesScope: (state: InstallationScope, scope: InstallationScope) => boolean;
export declare function matchesRecords(state: Installation, edits: StreamEdits): boolean;
export declare const fresh: (installation?: bigint) => Installation;
export declare const emptyStream: (caller?: Caller | null) => StreamRecord;
export declare const maxU64 = 18446744073709551615n;
export declare const hex: (value: bigint, width: number) => string;
export declare const streamHex: (id: StreamId) => string;
export declare const streamLock: (state: Installation, stream: string) => string;
export declare const queueLock: (state: InstallationScope, queue: bigint) => string;
export declare const queueKey: (queue: bigint, order: bigint) => string;
export declare function applyQueue(queue: Record<string, Stored>, edits: QueueEdits): void;
export declare const u64: (n: unknown) => n is bigint;
export declare function validCaller(c: Caller): boolean;
export declare function validHttpRequest(request: HttpRequest): boolean;
export declare class CorruptState extends Error {
}
export declare function randomGeneration(): bigint;
export declare function intact(s: Installation): boolean;
export declare function nextDeliveryUnit(queue: Installation['queue']): bigint;
export declare function installationRows(state: Installation, next?: (_lastGroup: number) => bigint): InstallationRows;
export declare function encodeState(value: Installation | StatePatch | StreamRecord | Stored): string;
export declare function decodeState(text: string): Installation;
export declare function decodeStored(text: string, key: string): Stored;
export declare function decodeRecord(text: string, name: string): StreamRecord;
interface StatePatch {
    directory?: string[];
    bound?: {
        caller: Caller | null;
    };
    streams: Record<string, StreamRecord | null>;
    queue?: Record<string, Stored | null>;
}
export declare const encodeEdits: (streams: StreamEdits, queue: QueueEdits) => string;
export declare function encodePatch(before: Installation, after: Installation): string;
export declare function applyPatch(state: Installation, text: string): void;
export declare const decimalU64: (value: string | null) => bigint | undefined;
export declare function claimStream(storage: Storage, state: Installation, previous: string | undefined, stream: string, record: StreamRecord, keepOld: boolean): Promise<Lease>;
export declare function replaceStream(storage: Storage, state: Installation, previous: string, stream: string, record: StreamRecord, keepOld: boolean): Promise<Lease>;
export declare function leaseIdleStream(storage: Storage, state: Installation, caller: Caller | null, held: {
    has(name: string): boolean;
}): Promise<[string, Lease]>;
export declare const sameCaller: (a: Caller | null, b: Caller | null) => boolean;
export declare function leaseStreams(storage: Storage, state: Installation): Promise<Array<[string, Lease]>>;
export declare function recover(state: Installation, stream: string, granted: boolean, onLost: (intent: bigint) => void): boolean;
