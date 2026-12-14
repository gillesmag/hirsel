export { equal } from './bindings.js';
import type { Frame, Group, GroupEvent, Row as SlotRow, Want } from './protocol/frame.js';
import type { EventFeed } from './event.js';
import { type Cover, type SlotCover } from './cover.js';
export type Access<T> = {
    tag: 'Pending' | 'Ended';
} | {
    tag: 'Ready';
    value: T;
};
export interface SubscriptionControl {
    readonly id: number;
    unsubscribe(): void;
}
export type Frozen<T> = T extends Uint8Array ? Readonly<T> : T extends ReadonlyMap<infer K, infer V> ? ReadonlyMap<K, V> : T extends object ? {
    readonly [K in keyof T]: Frozen<T[K]>;
} : T;
export type RowChange<Slots extends object> = {
    [S in keyof Slots]: {
        readonly slot: S;
        readonly key: string;
        readonly old?: Frozen<Slots[S]>;
        readonly new?: Frozen<Slots[S]>;
    };
}[keyof Slots];
export interface Change<V, Slots extends object> {
    readonly invalidated?: true;
    readonly replaced: boolean;
    readonly value?: {
        readonly old?: Frozen<V>;
        readonly new: Frozen<V>;
    };
    readonly rows: readonly RowChange<Slots>[];
}
export interface Subscription<V = Uint8Array, Slots extends object = Record<number, SlotRow>, Keys extends Record<keyof Slots, unknown> = Record<keyof Slots, Uint8Array>> extends SubscriptionControl {
    /** @internal Preserves type inference between the packaged and generated declarations. */
    readonly __subscriptionTypes?: {
        value: V;
        slots: Slots;
        keys: Keys;
    };
    value(): Access<Frozen<V>>;
    rows<S extends keyof Slots>(slot: S): Access<readonly Frozen<Slots[S]>[]>;
    map<S extends keyof Slots>(slot: S): Access<ReadonlyMap<string, Frozen<Slots[S]>>>;
    get<S extends keyof Slots>(slot: S, key: Keys[S]): Access<Frozen<Slots[S]> | undefined>;
    current(): boolean;
}
export interface SubscriptionCodec<V, Slots extends object, Keys extends Record<keyof Slots, unknown> = Record<keyof Slots, Uint8Array>> {
    value(bytes: Uint8Array): V;
    slot(position: number): keyof Slots;
    row(row: SlotRow): Slots[keyof Slots];
    key<S extends keyof Slots>(slot: S, value: Keys[S]): Uint8Array;
    encodeValue?(value: V): Uint8Array;
    encodeRow?<S extends keyof Slots>(slot: S, key: Uint8Array, row: Slots[S]): {
        raw: Uint8Array;
        decoded: Slots[S];
    };
    keyPrefixBytes?: number;
}
export interface CallOptions {
    deadlineMs?: number;
    signal?: AbortSignal;
    queue?: string;
}
export interface Sub extends ImageState {
    want: Want;
    args: Uint8Array;
    wireId?: number;
    handle: number;
    active: boolean;
    codec: SubscriptionCodec<unknown, ImageSlots, ImageSlots>;
    event?: EventFeed;
    restorable?: boolean;
    proof?: Proof;
    due?: boolean;
    cover?: ReadonlyMap<number, Cover>;
}
export type Proof = ReadonlyMap<bigint, bigint | null>;
export declare const key: (b: Uint8Array) => string;
export type ImageValue = {
    raw: Uint8Array;
    decoded: unknown;
    row?: SlotRow;
};
interface SlotImage {
    entries: Map<string, ImageValue>;
    map?: ReadonlyMap<string, unknown>;
    rows?: readonly unknown[];
}
export interface Image {
    value: ImageValue;
    slots: Map<PropertyKey, SlotImage>;
}
export type ImageSlots = Record<PropertyKey, unknown>;
export type ImageChange = Change<unknown, ImageSlots>;
type SlotEdits = Map<string, ImageValue | undefined>;
export interface ImageEdits {
    value?: ImageValue;
    slots: Map<PropertyKey, SlotEdits>;
}
export interface ImageState {
    image?: Image;
    restored?: boolean;
}
export type BatchFrame = Extract<Frame, {
    tag: 'Batch';
}>;
export interface GroupStep {
    sub: number;
    first: boolean;
    replaced: boolean;
    value: Uint8Array | undefined;
    rows: SlotRow[];
    events: GroupEvent[];
    covers: Map<number, Cover>;
}
export declare function groupCovers(group: Group): Map<number, Cover> | undefined;
export declare function imageCovers(sub: Sub): SlotCover[];
export declare function foldGroups(groups: readonly Group[]): Map<number, GroupStep>;
export declare const rawSubscription: SubscriptionCodec<Uint8Array, Record<number, SlotRow>>;
export declare function freezeDecoded(value: unknown): unknown;
export declare function stageImageValue(codec: SubscriptionCodec<unknown, ImageSlots, ImageSlots>, image: Image | undefined, group: {
    sub: number;
    rows: readonly SlotRow[];
}, replaced: boolean, bytes: Uint8Array | undefined): {
    id: number;
    replaced: boolean;
    value: {
        raw: Uint8Array<ArrayBufferLike>;
        decoded: unknown;
    } | undefined;
    slots: Map<PropertyKey, SlotEdits>;
};
export declare function applyImage(image: Image, { value, slots }: ImageEdits, rows?: RowChange<ImageSlots>[]): void;
export declare const sameImageValue: (a?: ImageValue, b?: ImageValue) => boolean;
export declare function slotEdits(slots: ImageEdits['slots'], slot: PropertyKey): SlotEdits;
export declare function commitImage(state: ImageState, edit: ReturnType<typeof stageImageValue>): ImageChange;
export declare const invalidation: ImageChange;
type ReaderState = ImageState & {
    active: boolean;
    handle?: number;
    want?: Want;
    args?: Uint8Array;
    proof?: Proof;
    due?: boolean;
};
export declare function subscriptionReader(handle: object): {
    state: ReaderState;
    codec: Sub["codec"];
} | undefined;
export declare function subscriptionHandle<V, Slots extends object, Keys extends Record<keyof Slots, unknown>>(sub: ReaderState, codec: SubscriptionCodec<unknown, ImageSlots, ImageSlots>, unsubscribe: () => void): Subscription<V, Slots, Keys>;
