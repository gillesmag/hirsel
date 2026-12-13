import { type KeptDriver, type OfflinePolicy } from './kept.js';
import type { Caller } from './persistence.js';
export declare class NodeKept implements KeptDriver {
    private readonly imagesPath;
    readonly codeBytesMax: number;
    private readonly headersPath;
    private readonly contentPath;
    private readonly codePath;
    private readonly policyPath;
    constructor(directory: string, imagesPath: string, codeBytesMax: number);
    private headerPath;
    header(key: string): Promise<Uint8Array | null>;
    headers(): Promise<Array<[string, Uint8Array]>>;
    swap(key: string, expect: Uint8Array | null, next: Uint8Array | null): Promise<boolean>;
    putContent(digest: Uint8Array, bytes: Uint8Array): Promise<void>;
    content(digest: Uint8Array): Promise<Uint8Array | null>;
    contents(): Promise<Map<string, number>>;
    deleteContent(digest: string): Promise<void>;
    putCode(digest: Uint8Array, bytes: Uint8Array): Promise<void>;
    code(digest: Uint8Array): Promise<Uint8Array | null>;
    codes(): Promise<Map<string, number>>;
    deleteCode(digest: string): Promise<void>;
    bytes(): Promise<number>;
    evictOrdinary(keep: number): Promise<void>;
    policy(caller: Caller): Promise<OfflinePolicy>;
    setPolicy(caller: Caller, policy: OfflinePolicy): Promise<void>;
}
