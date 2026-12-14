import type { EntryKind } from './client-api.js';
import type { CallOptions, SubscriptionControl } from './image.js';
import { type Coverage, type Demand, type Input, type KeyedSlot, type KeyOf, type LocalCodec, type QueryShape, type RowOf, type Scope, type SlotDescriptor, type SlotName } from './local-domain.js';
import type { Want } from './protocol/frame.js';
import type { PendingCall } from './publication.js';
export { all, both } from './local-domain.js';
export type { Bound, Coverage, Cursor, Demand, Input, LocalCodec, QueryShape, Scope, SlotDescriptor, SlotKind, SlotShape, Span, Step } from './local-domain.js';
export type Basis = {
    readonly id: string;
    readonly freshness: 'live' | 'saved';
};
export type Mode = 'committed' | 'predicted' | 'scenario';
export interface Observation<T, M extends Mode> {
    readonly value: T;
    readonly basis: Basis;
    readonly mode: M;
    readonly intents: readonly bigint[];
    readonly decided: readonly bigint[];
    readonly pending: readonly bigint[];
}
export type Blocked = {
    readonly tag: 'NeedsData';
    readonly slot: string;
    readonly demand: readonly Demand[];
} | {
    readonly tag: 'Repairing' | 'Pending' | 'Ended';
} | {
    readonly tag: 'Unavailable';
    readonly reason: string;
} | {
    readonly tag: 'RuleFault';
    readonly cause: unknown;
};
export type Answer<T, M extends Mode = 'committed' | 'predicted'> = {
    readonly tag: 'Ready';
    readonly observation: Observation<T, M>;
} | Blocked;
export type Pin = {
    readonly tag: 'Ready';
    readonly basis: Basis;
    readonly bytes: bigint;
    readonly unpin: () => Promise<void>;
} | {
    readonly tag: 'Incomplete';
    readonly missing: readonly Demand[];
} | {
    readonly tag: 'Capacity';
    readonly required: bigint;
    readonly available: bigint;
} | {
    readonly tag: 'Unsupported' | 'Refused';
};
declare const argsBrand: unique symbol;
export interface EntryDescriptor<A = unknown> {
    readonly key: string;
    readonly kind: EntryKind;
    readonly want: Want;
    readonly [argsBrand]?: (args: A) => void;
}
export interface QueryDescriptor {
    readonly want: Want;
    readonly slots: readonly SlotDescriptor[];
    readonly retention?: {
        readonly tag: 'Volatile' | 'Cached';
    } | {
        readonly tag: 'Pinnable';
        readonly maxBytes: bigint;
    };
}
export type Command<A> = ((args: A, options?: CallOptions) => PendingCall<unknown>) & {
    readonly entry: EntryDescriptor<A>;
};
export type Decision<R> = {
    readonly tag: 'Ok';
    readonly value: R;
} | {
    readonly tag: 'Error';
    readonly reason: unknown;
};
export type Edit<Q extends QueryShape> = {
    [S in KeyedSlot<Q>]: {
        readonly tag: 'Put';
        readonly slot: S;
        readonly key: KeyOf<Q, S>;
        readonly row: RowOf<Q, S>;
    } | {
        readonly tag: 'Delete';
        readonly slot: S;
        readonly key: KeyOf<Q, S>;
    };
}[KeyedSlot<Q>];
declare const ruleBrand: unique symbol;
export interface Rule<A, N> {
    readonly [ruleBrand]?: {
        args: (args: A) => void;
        need: N;
    };
}
type Fits<Q extends QueryShape> = {
    [S in SlotName<Q>]: {
        readonly slot: S;
        readonly key: KeyOf<Q, S>;
        readonly row: (row: RowOf<Q, S>) => RowOf<Q, S>;
    };
}[SlotName<Q>] | {
    readonly query: (query: Q) => Q;
};
declare const queryBrand: unique symbol;
export interface Viewable<Q extends QueryShape> extends SubscriptionControl {
    readonly [queryBrand]?: Q;
}
export type Standing = 'open' | 'decided' | 'withheld';
export interface LocalIntent {
    readonly id: bigint;
    readonly order: bigint;
    readonly want: Want;
    readonly args: unknown;
    readonly standing: Standing;
}
export type LocalPublication = {
    readonly tag: 'Pending' | 'Ended';
} | {
    readonly tag: 'Unavailable';
    readonly reason: string;
} | {
    readonly tag: 'Ready';
    readonly basis: Basis;
    readonly repairing: boolean;
    readonly image: ReadonlyMap<string, ReadonlyMap<string, unknown>>;
    readonly coverage: Readonly<Record<string, Coverage>>;
    readonly intents: readonly LocalIntent[];
};
export interface LocalFeed {
    readonly query: QueryDescriptor;
    readonly args: unknown;
    readonly codec: LocalCodec;
    current(): LocalPublication;
    observe(listener: () => void): () => void;
    release(): void;
    pin?(): Promise<Pin>;
}
export declare function attachLocalFeed(handle: SubscriptionControl, feed: LocalFeed): void;
export declare const MAX_EDITS = 1024;
export declare const MAX_DRAFTS = 64;
export declare function replace<A, const S extends string, const K, R>(command: Command<A>, slot: S, keyOf: (args: A) => K, change: (row: R, args: A) => Decision<R>): Rule<A, {
    readonly slot: S;
    readonly key: K;
    readonly row: (row: R) => R;
}>;
export declare function rule<Q extends QueryShape, A, T>(command: Command<A>, select: (scope: Scope<Q>, args: A) => Input<T>, transform: (input: T, args: A) => readonly Edit<Q>[]): Rule<A, {
    readonly query: (query: Q) => Q;
}>;
export type Select<Q extends QueryShape, A, T> = (scope: Scope<Q>, args: A) => Input<T>;
export type Drafts<W extends readonly unknown[]> = {
    readonly [I in keyof W]: readonly [Command<W[I]>, NoInfer<W[I]>];
};
export interface WhatIf<W extends readonly unknown[]> {
    readonly with: Drafts<W>;
}
export interface LocalOptions {
    readonly onError?: (error: unknown) => void;
}
export interface View<Q extends QueryShape> {
    read<A, T>(select: Select<Q, A, T>, args: NoInfer<A>): Answer<T>;
    read<A, T, const W extends readonly unknown[]>(select: Select<Q, A, T>, args: NoInfer<A>, options: WhatIf<W>): Answer<T, 'scenario'>;
    committed<A, T>(select: Select<Q, A, T>, args: NoInfer<A>): Answer<T, 'committed'>;
    watch<A, T>(select: Select<Q, A, T>, args: NoInfer<A>, onChange: (answer: Answer<T>) => void): () => void;
    pin(): Promise<Pin>;
    close(): void;
}
export declare function local<Q extends QueryShape>(handle: Viewable<Q>, ruleList?: readonly Rule<any, Fits<NoInfer<Q>>>[], { onError }?: LocalOptions): View<Q>;
