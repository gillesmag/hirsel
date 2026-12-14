import { type Snapshot } from './persistence.js';
export type Span = readonly [lo: Uint8Array | null, hi: Uint8Array | null];
export type Cover = {
    readonly tag: 'Opaque';
} | {
    readonly tag: 'Covered';
    readonly spans: readonly Span[];
    readonly tail: number | null;
};
export interface SlotCover {
    readonly slot: number;
    readonly cover: Cover;
}
export interface Content {
    readonly snapshot: Snapshot;
    readonly cover: readonly SlotCover[];
}
export type Answer = {
    readonly tag: 'Known';
    readonly row: Uint8Array | null;
} | {
    readonly tag: 'NeedsData';
};
export declare function slotKey(key: Uint8Array, prefix: number): Uint8Array;
export declare function slotCover(cover: Cover, prefix: number): Cover;
export declare function normalizeSpans(spans: readonly Span[]): Span[];
export declare function normalizeContent(snapshot: Snapshot, cover: readonly SlotCover[]): Content | null;
export declare function encodeContent({ snapshot: { value, rows }, cover }: Content): Uint8Array;
export declare function decodeContent(bytes: Uint8Array): Content | null;
export declare function lookup({ snapshot, cover }: Content, slot: number, key: Uint8Array): Answer;
