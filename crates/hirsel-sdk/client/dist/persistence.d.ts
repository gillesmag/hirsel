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
    readonly sent?: true;
    readonly retained?: {
        readonly outcome: RetainedOutcome;
        readonly deliveryVersion?: bigint;
    };
}
export interface StreamRecord {
    readonly caller: Caller | null;
    next: bigint;
    pending?: Pending;
    retired: boolean;
    readonly id?: StreamId;
    minter: bigint | null;
    sent: boolean;
}
export declare const RECOVERY_VERSION = 7;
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
export interface Storage {
    readonly version: number;
    readonly durability?: 'crash';
    readonly discarded?: number;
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
export declare const matchesRecords: (state: Installation, edits: StreamEdits) => boolean;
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
export declare function leaseIdleStream(storage: Storage, state: Installation, caller: Caller | null, held: ReadonlyMap<string, unknown>): Promise<[string, Lease]>;
export declare const sameCaller: (a: Caller | null, b: Caller | null) => boolean;
export declare function leaseStreams(storage: Storage, state: Installation): Promise<Array<[string, Lease]>>;
export declare function recover(state: Installation, stream: string, granted: boolean, onLost: (intent: bigint) => void): boolean;
