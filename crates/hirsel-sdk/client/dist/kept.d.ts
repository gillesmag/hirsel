import type { Caller, StreamId } from './protocol/frame.js';
import { type Installation, type Snapshot, type Storage } from './persistence.js';
import { type SlotCover } from './cover.js';
export interface QueueProof {
    readonly caller: Caller;
    readonly history: {
        readonly hi: bigint;
        readonly lo: bigint;
    };
    readonly generation: bigint;
    readonly token: bigint;
    readonly stream: StreamId;
}
export interface Progress {
    readonly proof: QueueProof;
    readonly through: bigint | null;
}
export interface Basis {
    readonly deployment: Uint8Array;
    readonly history: {
        readonly hi: bigint;
        readonly lo: bigint;
    };
    readonly branch: number;
    readonly version: bigint;
}
export interface CodeRef {
    readonly name: string;
    readonly digest: Uint8Array;
    readonly bytes: number;
}
export interface Artifact {
    readonly ref: CodeRef;
    readonly bytes: Uint8Array;
}
export type KeptState = 'eligible' | 'suspended' | 'revoked';
export interface KeptHeader {
    readonly key: string;
    readonly caller: Caller;
    readonly pin: bigint;
    readonly generation: bigint;
    readonly state: KeptState;
    readonly basis: Basis | null;
    readonly release: readonly CodeRef[];
    readonly content: {
        readonly digest: Uint8Array;
        readonly bytes: number;
    } | null;
    readonly progress: readonly Progress[];
    readonly maxBytes: number;
}
export interface KeptDriver {
    readonly codeBytesMax: number;
    header(key: string): Promise<Uint8Array | null>;
    headers(): Promise<Array<[key: string, bytes: Uint8Array]>>;
    putContent(digest: Uint8Array, bytes: Uint8Array): Promise<void>;
    content(digest: Uint8Array): Promise<Uint8Array | null>;
    contents(): Promise<Map<string, number>>;
    putCode(digest: Uint8Array, bytes: Uint8Array): Promise<void>;
    code(digest: Uint8Array): Promise<Uint8Array | null>;
    codes(): Promise<Map<string, number>>;
    swap(key: string, expect: Uint8Array | null, next: Uint8Array | null): Promise<boolean>;
    evictOrdinary(keep: number): Promise<void>;
    deleteContent(digest: string): Promise<void>;
    deleteCode(digest: string): Promise<void>;
    policy(caller: Caller): Promise<OfflinePolicy>;
    setPolicy(caller: Caller, policy: OfflinePolicy): Promise<void>;
}
export type OfflinePolicy = 'allow' | 'locked';
export type PinResult = {
    tag: 'Ready';
    basis: Basis;
    bytes: number;
    pin: bigint;
    unpin: () => Promise<boolean>;
} | {
    tag: 'Incomplete';
    needs: readonly string[];
} | {
    tag: 'Capacity';
    required: number;
    available: number;
} | {
    tag: 'Unsupported';
    capability: 'durable-storage' | 'offline-release';
} | {
    tag: 'Refused';
    reason: string;
};
export type Attestation = {
    tag: 'Through';
    through: bigint | null;
} | {
    tag: 'Unattested';
};
export interface Restored {
    readonly proof: QueueProof;
    readonly through: bigint | null;
    readonly attestation: Attestation;
}
export type OpenResult = {
    tag: 'Saved';
    basis: Basis;
    snapshot: Snapshot;
    cover: readonly SlotCover[];
    progress: readonly Restored[];
    pin: bigint;
    maxBytes: number;
    historical: boolean;
} | {
    tag: 'Unsupported';
    capability: 'durable-storage' | 'offline-release';
} | {
    tag: 'Refused';
    reason: string;
};
export interface PinRequest {
    readonly key: string;
    readonly caller: Caller;
    readonly snapshot: Snapshot;
    readonly cover: readonly SlotCover[];
    readonly basis: Basis;
    readonly progress: readonly Progress[];
    readonly release: readonly Artifact[];
    readonly maxBytes: number | null;
    readonly needs: readonly string[];
}
export interface Authority {
    readonly caller: Caller | null;
    readonly generation: bigint;
}
export declare const digestHex: (bytes: Uint8Array) => string;
export declare function sha256(bytes: Uint8Array): Promise<Uint8Array>;
export declare function encodeHeader(header: KeptHeader): Promise<Uint8Array>;
export declare function decodeHeader(bytes: Uint8Array, key: string): Promise<KeptHeader>;
export declare class KeptImages {
    private readonly storage;
    private readonly bytesMax;
    private readonly authority;
    private revocations;
    private suspensions;
    private invalidating;
    constructor(storage: Storage, bytesMax: number, authority: () => Authority | null);
    get epoch(): number;
    private get driver();
    /** The pin a stored record of `key` holds for `caller`, null when none is stored, or 'other' for a
     * record this client cannot claim: corrupt, revoked or another account's. */
    held(key: string, caller: Caller): Promise<bigint | null | 'other'>;
    pin(request: PinRequest): Promise<PinResult>;
    refresh(request: PinRequest, pin: bigint, complete: boolean): Promise<PinResult>;
    private store;
    private leased;
    private read;
    private usage;
    private room;
    collect(driver?: KeptDriver | undefined): Promise<void>;
    private sweep;
    unpin(key: string, pin: bigint): Promise<boolean>;
    suspend(caller: Caller | null): Promise<void>;
    private invalidate;
    revoke(): Promise<void>;
    private rewrite;
    setOffline(caller: Caller, policy: OfflinePolicy): Promise<void>;
    remove(caller: Caller): Promise<void>;
    list(caller: Caller): Promise<KeptHeader[]>;
    open(key: string, caller: Caller, release: readonly CodeRef[], state: Installation | null): Promise<OpenResult>;
}
