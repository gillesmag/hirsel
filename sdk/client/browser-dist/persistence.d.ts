import type { Caller, StreamId, Want } from './protocol/frame.js';
export type { Caller, StreamId } from './protocol/frame.js';
export interface HttpRequest {
    readonly path: string;
    readonly body?: string;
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
export declare const RECOVERY_VERSION = 6;
export interface Installation {
    readonly version: typeof RECOVERY_VERSION;
    readonly installation: bigint;
    readonly generation: bigint;
    directory: string[];
    streams: Record<string, StreamRecord>;
}
export interface Lease {
    release(): Promise<void>;
    lost: Promise<void>;
}
export declare const replaceRecords: unique symbol;
export interface Storage {
    readonly durability?: 'crash';
    lock(name: string, wait: boolean): Promise<Lease | null>;
    read(records?: typeof replaceRecords): Promise<Installation | null>;
    write(state: Installation, records?: typeof replaceRecords): Promise<void>;
}
export declare function copyInstallation(state: Installation, records?: typeof replaceRecords): Installation;
export declare const fresh: (installation?: bigint) => Installation;
export declare const emptyStream: (caller?: Caller | null) => StreamRecord;
export declare const maxU64 = 18446744073709551615n;
export declare const hex: (value: bigint, width: number) => string;
export declare const streamHex: (id: StreamId) => string;
export declare const streamLock: (state: Installation, stream: string) => string;
export declare const u64: (n: unknown) => n is bigint;
export declare function validCaller(c: Caller): boolean;
export declare function validHttpRequest(request: HttpRequest): boolean;
export declare class CorruptState extends Error {
}
export declare function randomGeneration(): bigint;
export declare function intact(s: Installation): boolean;
export declare function encodeState(value: Installation | StatePatch): string;
export declare function decodeState(text: string): Installation;
interface StatePatch {
    directory?: string[];
    streams: Record<string, StreamRecord | null>;
}
export declare function encodePatch(before: Installation, after: Installation): string;
export declare function applyPatch(state: Installation, text: string): void;
export declare const decimalU64: (value: string | null) => bigint | undefined;
export declare function claimStream(storage: Storage, state: Installation, previous: string | undefined, stream: string, record: StreamRecord, keepOld: boolean): Promise<Lease>;
export declare function replaceStream(storage: Storage, state: Installation, previous: string, stream: string, record: StreamRecord, keepOld: boolean): Promise<Lease>;
export declare const sameCaller: (a: Caller | null, b: Caller | null) => boolean;
export declare function leaseStreams(storage: Storage, state: Installation): Promise<Array<[string, Lease]>>;
export declare function recover(state: Installation, stream: string, granted: boolean, onLost: () => void): boolean;
