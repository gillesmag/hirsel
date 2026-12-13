export type Bound<K> = {
    readonly tag: 'Unbounded';
} | {
    readonly tag: 'Included' | 'Excluded';
    readonly key: K;
};
export type Span = {
    readonly lo: Bound<Uint8Array>;
    readonly hi: Bound<Uint8Array>;
};
export type Coverage = {
    readonly tag: 'Opaque';
} | {
    readonly tag: 'Covered';
    readonly spans: readonly Span[];
    readonly tail?: number;
};
export type SlotKind = 'table' | 'seqtable' | 'log' | 'groups' | 'cell';
export type Demand = {
    readonly slot: string;
    readonly lo: Bound<Uint8Array>;
    readonly hi: Bound<Uint8Array>;
} | {
    readonly slot: string;
    readonly tail: number;
};
export interface SlotShape {
    readonly row: unknown;
    readonly key: unknown;
    readonly kind: SlotKind;
    readonly disclosed: boolean;
}
export interface QueryShape {
    readonly args: unknown;
    readonly slots: {
        readonly [name: string]: SlotShape;
    };
}
export type SlotName<Q extends QueryShape> = keyof Q['slots'] & string;
export type RowOf<Q extends QueryShape, S extends SlotName<Q>> = Q['slots'][S]['row'];
export type KeyOf<Q extends QueryShape, S extends SlotName<Q>> = Q['slots'][S]['key'];
type Where<Q extends QueryShape, P> = {
    [S in SlotName<Q>]: Q['slots'][S] extends P ? S : never;
}[SlotName<Q>];
export type PointSlot<Q extends QueryShape> = Where<Q, {
    kind: 'table' | 'seqtable' | 'log' | 'groups';
    disclosed: true;
}>;
export type RangeSlot<Q extends QueryShape> = PointSlot<Q>;
export type CellSlot<Q extends QueryShape> = Where<Q, {
    kind: 'cell';
    disclosed: true;
}>;
export type LogSlot<Q extends QueryShape> = Where<Q, {
    kind: 'log';
    disclosed: true;
}>;
export type KeyedSlot<Q extends QueryShape> = Where<Q, {
    kind: 'table' | 'seqtable' | 'log' | 'groups';
}>;
declare const inputBrand: unique symbol;
export interface Input<T> {
    readonly [inputBrand]: T;
    map<U>(fn: (input: T) => U): Input<U>;
}
export type Step<R> = {
    readonly tag: 'Row';
    readonly row: R;
} | {
    readonly tag: 'End';
} | {
    readonly tag: 'NeedsData';
};
export interface Cursor<R> {
    next(): Step<R>;
}
export interface Scope<Q extends QueryShape> {
    readonly args: Q['args'];
    rows<S extends SlotName<Q>>(slot: S): Input<readonly RowOf<Q, S>[]>;
    point<S extends PointSlot<Q>>(slot: S, key: KeyOf<Q, S>): Input<RowOf<Q, S> | undefined>;
    range<S extends RangeSlot<Q>>(slot: S, lo: Bound<KeyOf<Q, S>>, hi: Bound<KeyOf<Q, S>>): Input<readonly RowOf<Q, S>[]>;
    cursor<S extends RangeSlot<Q>>(slot: S, lo: Bound<KeyOf<Q, S>>, hi: Bound<KeyOf<Q, S>>): Cursor<RowOf<Q, S>>;
    cell<S extends CellSlot<Q>>(slot: S): Input<RowOf<Q, S> | undefined>;
    tail<S extends LogSlot<Q>>(slot: S, n: number): Input<readonly RowOf<Q, S>[]>;
}
export interface SlotDescriptor {
    readonly name: string;
    readonly kind: SlotKind;
    readonly disclosed: boolean;
}
export interface LocalCodec {
    key(slot: string, key: unknown): Uint8Array;
    row(slot: string, key: Uint8Array, row: unknown): unknown;
}
type Cut = string | null;
interface Interval {
    readonly lo: string;
    readonly hi: Cut;
    readonly after: Bound<Uint8Array>;
}
export interface SlotState {
    readonly name: string;
    readonly kind: SlotKind;
    readonly disclosed: boolean;
    readonly rows: ReadonlyMap<string, unknown>;
    readonly cover?: readonly Interval[];
    readonly tail: number;
    sorted?: readonly string[];
    list?: readonly unknown[];
}
export type Frame = ReadonlyMap<string, SlotState>;
export declare function normalize(spans: readonly Span[]): readonly Interval[];
export declare function contains(slot: SlotState, key: string): boolean;
export declare function frame(slots: readonly SlotDescriptor[], image: ReadonlyMap<string, ReadonlyMap<string, unknown>>, coverage: Readonly<Record<string, Coverage>>): Frame;
export interface Edit {
    readonly slot: string;
    readonly key: string;
    readonly row: unknown;
}
export declare function applyEdits(base: Frame, edits: readonly Edit[]): Frame;
export declare function inputOf(scope: ReadScope, value: unknown): {
    known: boolean;
    value: unknown;
};
type Inputs<T extends readonly unknown[]> = {
    readonly [I in keyof T]: Input<T[I]>;
};
export declare function all<const T extends readonly unknown[]>(...parts: Inputs<T>): Input<T>;
export declare const both: <A, B>(a: Input<A>, b: Input<B>) => Input<readonly [A, B]>;
export declare class ReadScope {
    readonly frame: Frame;
    readonly codec: LocalCodec;
    readonly args: unknown;
    open: boolean;
    readonly demands: Demand[];
    readonly touched: Set<string>;
    constructor(frame: Frame, codec: LocalCodec, args: unknown);
    check(): void;
    slot(name: string, use: 'rows' | 'point' | 'range' | 'cell' | 'tail'): SlotState;
    miss<T>(demand: Demand): Input<T>;
    rows(name: string): Input<readonly unknown[]>;
    point(name: string, key: unknown): Input<unknown>;
    cell(name: string): Input<unknown>;
    encodeBound(name: string, bound: Bound<unknown>): Bound<Uint8Array>;
    cursor(name: string, lo: Bound<unknown>, hi: Bound<unknown>): Cursor<unknown>;
    range(name: string, lo: Bound<unknown>, hi: Bound<unknown>): Input<readonly unknown[]>;
    tail(name: string, n: number): Input<readonly unknown[]>;
    facade<Q extends QueryShape>(): Scope<Q>;
}
export {};
